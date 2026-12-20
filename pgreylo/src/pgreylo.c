/*
 * pgreylo.c
 *
 * The `reylo` extension: what Postgres knows about the type of a statement, from inside the server.
 *
 *   reylo.describe(query)  what Parse/Describe reports on the wire, as JSON
 *   reylo.analyze(query)   Reylo's analysis of the statement, by the engine its other hosts run
 *
 * The engine (src/lib.rs, Rust) runs in a process this backend forks for each analysis, and asks
 * this one, over a socket, for statements to be described and catalog queries to be run:
 * describe_need() and query_need() below. None of the engine's work is done in the backend, so
 * nothing it does can end the backend: a refused allocation ends the engine's process, which is
 * reported as out of memory, and all the analysis took goes back to the system with it. The backend
 * waits on its latch for each frame, so a cancel or a shutdown ends the engine's process at once.
 *
 * Each need runs in a subtransaction under PG_TRY, as a PL/pgSQL EXCEPTION block does, and an error
 * becomes the need's answer: a probe the server refuses proves nothing, and the analysis goes on.
 * An error that must not be swallowed (a cancel, a shutdown, out of memory) is kept, the engine is
 * ended, and the error is thrown.
 */
#include "postgres.h"

#include <signal.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>
#include <fcntl.h>
#ifdef __GLIBC__
#include <malloc.h>
#endif
#ifdef __linux__
#include <sys/prctl.h>
#endif

#include "access/htup_details.h"
#include "access/xact.h"
#include "catalog/pg_attribute.h"
#include "catalog/pg_class.h"
#include "catalog/pg_constraint.h"
#include "catalog/pg_inherits.h"
#include "catalog/pg_type.h"
#include "executor/spi.h"
#include "fmgr.h"
#include "lib/stringinfo.h"
#include "miscadmin.h"
#include "nodes/nodeFuncs.h"
#include "parser/analyze.h"
#include "parser/parser.h"
#include "storage/fd.h"
#include "storage/ipc.h"
#include "storage/latch.h"
#include "tcop/pquery.h"
#include "tcop/tcopprot.h"
#include "tcop/utility.h"
#include "utils/builtins.h"
#include "utils/guc.h"
#include "utils/json.h"
#include "utils/jsonb.h"
#include "utils/lsyscache.h"
#include "utils/memutils.h"
#include "utils/resowner.h"
#include "utils/syscache.h"
#include "utils/wait_event.h"

PG_MODULE_MAGIC;

#define REYLO_EXTENSION_VERSION "0.1.0"

/* The longest statement reylo.analyze reads: the time and memory an analysis takes grow with it. */
#define MAX_STATEMENT (1024 * 1024)

/* The engine, src/lib.rs, and the status its process ends with when the system refuses it memory. */
extern int	pgreylo_engine(int socket, const char *sql);
extern const char *pgreylo_version(void);

#define ENGINE_OUT_OF_MEMORY 3

/* ------------------------------------------------------------------------------------------
 * Describe: parse analysis with inferred parameter types, as the extended protocol's Parse does
 * ------------------------------------------------------------------------------------------ */

typedef struct Described
{
	int			nparams;
	Oid		   *param_types;
	List	   *targets;		/* the TargetEntry list the rows come from, or NIL */
	TupleDesc	utility;		/* a utility statement's rows (EXPLAIN, SHOW), or NULL */
} Described;

static void
describe_statement(const char *sql, Described *d)
{
	List	   *raw;
	RawStmt    *stmt;
	Query	   *query;
	List	   *rewritten;
	int			i;

	memset(d, 0, sizeof(*d));
	raw = raw_parser(sql, RAW_PARSE_DEFAULT);
	if (raw == NIL)
		return;
	if (list_length(raw) > 1)
		ereport(ERROR,
				(errcode(ERRCODE_SYNTAX_ERROR),
				 errmsg("cannot insert multiple commands into a prepared statement")));
	stmt = linitial_node(RawStmt, raw);
#if PG_VERSION_NUM >= 150000
	query = parse_analyze_varparams(stmt, sql, &d->param_types, &d->nparams, NULL);
#else
	query = parse_analyze_varparams(stmt, sql, &d->param_types, &d->nparams);
#endif
	for (i = 0; i < d->nparams; i++)
	{
		if (d->param_types[i] == InvalidOid || d->param_types[i] == UNKNOWNOID)
			ereport(ERROR,
					(errcode(ERRCODE_INDETERMINATE_DATATYPE),
					 errmsg("could not determine data type of parameter $%d", i + 1)));
	}
	rewritten = pg_rewrite_query(query);

	/* The rows a prepared statement reports: plancache.c's PlanCacheComputeResultDesc. */
	switch (ChoosePortalStrategy(rewritten))
	{
		case PORTAL_ONE_SELECT:
		case PORTAL_ONE_MOD_WITH:
			d->targets = linitial_node(Query, rewritten)->targetList;
			break;
		case PORTAL_ONE_RETURNING:
			{
				ListCell   *lc;

				foreach(lc, rewritten)
				{
					Query	   *q = lfirst_node(Query, lc);

					if (q->canSetTag)
					{
						d->targets = q->returningList;
						break;
					}
				}
				break;
			}
		case PORTAL_UTIL_SELECT:
			d->utility = UtilityTupleDescriptor(linitial_node(Query, rewritten)->utilityStmt);
			break;
		case PORTAL_MULTI_QUERY:
			break;
	}
}

static void
json_key(StringInfo out, const char *key)
{
	escape_json(out, key);
	appendStringInfoChar(out, ':');
}

/*
 * Whether every row a scan of `table` reads has a value in its column `attnum` (named `attname`):
 * the column's NOT NULL is valid, and so is the same column's in every inheritance child and
 * partition, whose rows a scan of the parent reads. `attnotnull` alone says neither: PostgreSQL 18
 * sets it for a constraint added NOT VALID, which leaves the rows already there unchecked, and a
 * parent's flag says nothing of a child that allows NULL. Nor does a foreign table's, whose rows
 * the server never checks against its constraints. The engine's catalog reads hold the same test
 * (`not_null_rows` in engine/postgres/src/pgtypes.rs).
 */
static bool
reads_not_null(Oid table, AttrNumber attnum, const char *attname)
{
	List	   *relations = find_all_inheritors(table, AccessShareLock, NULL);
	ListCell   *lc;

	foreach(lc, relations)
	{
		Oid			relation = lfirst_oid(lc);
		AttrNumber	column = relation == table ? attnum : get_attnum(relation, attname);
		HeapTuple	tuple;
		bool		not_null;

		if (column == InvalidAttrNumber || get_rel_relkind(relation) == RELKIND_FOREIGN_TABLE)
			return false;
		tuple = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relation), Int16GetDatum(column));
		if (!HeapTupleIsValid(tuple))
			return false;
		not_null = ((Form_pg_attribute) GETSTRUCT(tuple))->attnotnull;
		ReleaseSysCache(tuple);
		if (!not_null)
			return false;
#if PG_VERSION_NUM >= 180000
		{
			HeapTuple	constraint = findNotNullConstraintAttnum(relation, column);

			if (HeapTupleIsValid(constraint))
			{
				bool		valid = ((Form_pg_constraint) GETSTRUCT(constraint))->convalidated;

				heap_freetuple(constraint);
				if (!valid)
					return false;
			}
		}
#endif
	}
	return true;
}

/*
 * One result column. `facts` adds what a reader of reylo.describe wants and a driver's describe
 * does not carry: the type's name, and the origin column's relation, name and NOT NULL, the one a
 * read may trust (`reads_not_null`).
 */
static void
column_json(StringInfo out, const char *name, Oid type, int32 typmod, Oid table, AttrNumber attnum, bool facts)
{
	/* RowDescription hides a domain behind its base type (printtup.c); a client that describes
	 * over the wire sees the base type, so the engine in the server must see the same. */
	type = getBaseTypeAndTypmod(type, &typmod);
	appendStringInfoChar(out, '{');
	json_key(out, "name");
	escape_json(out, name ? name : "?column?");
	appendStringInfo(out, ",\"oid\":%u,\"typmod\":%d,\"table\":%u,\"attnum\":%d", type, typmod, table, attnum);
	if (facts)
	{
		appendStringInfoChar(out, ',');
		json_key(out, "type");
		escape_json(out, format_type_with_typemod(type, typmod));
		if (OidIsValid(table) && attnum > 0)
		{
			HeapTuple	tuple = SearchSysCache2(ATTNUM, ObjectIdGetDatum(table), Int16GetDatum(attnum));

			if (HeapTupleIsValid(tuple))
			{
				Form_pg_attribute att = (Form_pg_attribute) GETSTRUCT(tuple);
				char	   *relation = get_rel_name(table);
				char	   *schema = get_namespace_name(get_rel_namespace(table));

				appendStringInfoChar(out, ',');
				json_key(out, "relation");
				escape_json(out, quote_qualified_identifier(schema, relation));
				appendStringInfoChar(out, ',');
				json_key(out, "column");
				escape_json(out, NameStr(att->attname));
				appendStringInfo(out, ",\"not_null\":%s", reads_not_null(table, attnum, NameStr(att->attname)) ? "true" : "false");
				ReleaseSysCache(tuple);
			}
		}
	}
	appendStringInfoChar(out, '}');
}

/* {"params":[…],"columns":[…]}; with `facts`, a parameter is {"oid","type"} and not a bare oid. */
static void
described_json(StringInfo out, const Described *d, bool facts)
{
	int			i;
	bool		first = true;

	appendStringInfoString(out, "{\"params\":[");
	for (i = 0; i < d->nparams; i++)
	{
		if (i > 0)
			appendStringInfoChar(out, ',');
		if (facts)
		{
			appendStringInfo(out, "{\"oid\":%u,", d->param_types[i]);
			json_key(out, "type");
			escape_json(out, format_type_be(d->param_types[i]));
			appendStringInfoChar(out, '}');
		}
		else
			appendStringInfo(out, "%u", d->param_types[i]);
	}
	appendStringInfoString(out, "],\"columns\":[");
	if (d->utility != NULL)
	{
		for (i = 0; i < d->utility->natts; i++)
		{
			Form_pg_attribute att = TupleDescAttr(d->utility, i);

			if (i > 0)
				appendStringInfoChar(out, ',');
			column_json(out, NameStr(att->attname), att->atttypid, att->atttypmod, InvalidOid, 0, facts);
		}
	}
	else
	{
		ListCell   *lc;

		foreach(lc, d->targets)
		{
			TargetEntry *tle = lfirst_node(TargetEntry, lc);

			if (tle->resjunk)
				continue;
			if (!first)
				appendStringInfoChar(out, ',');
			first = false;
			column_json(out, tle->resname, exprType((Node *) tle->expr), exprTypmod((Node *) tle->expr),
						tle->resorigtbl, tle->resorigcol, facts);
		}
	}
	appendStringInfoString(out, "]}");
}

/* ------------------------------------------------------------------------------------------
 * The engine's two needs
 * ------------------------------------------------------------------------------------------ */

typedef struct QueryNeed
{
	const char *sql;
	size_t		nparams;
	const char *const *params;
} QueryNeed;

static void
describe_need(void *arg, StringInfo out)
{
	Described	d;

	describe_statement((const char *) arg, &d);
	appendStringInfoString(out, "{\"describe\":");
	described_json(out, &d, false);
	appendStringInfoChar(out, '}');
}

/* A value as JSON: what a driver hands its caller for the same column. */
static void
datum_json(StringInfo out, Datum value, bool isnull, Oid type)
{
	Oid			output;
	bool		varlena;

	if (isnull)
	{
		appendStringInfoString(out, "null");
		return;
	}
	switch (type)
	{
		case BOOLOID:
			appendStringInfoString(out, DatumGetBool(value) ? "true" : "false");
			return;
		case INT2OID:
			appendStringInfo(out, "%d", (int) DatumGetInt16(value));
			return;
		case INT4OID:
			appendStringInfo(out, "%d", DatumGetInt32(value));
			return;
		case INT8OID:
			appendStringInfo(out, INT64_FORMAT, DatumGetInt64(value));
			return;
		case OIDOID:
			appendStringInfo(out, "%u", DatumGetObjectId(value));
			return;
		default:
			break;
	}
	if (OidIsValid(get_element_type(type)))
	{
		appendStringInfoString(out, TextDatumGetCString(DirectFunctionCall1(array_to_json, value)));
		return;
	}
	getTypeOutputInfo(type, &output, &varlena);
	if (type == JSONOID || type == JSONBOID)
		appendStringInfoString(out, OidOutputFunctionCall(output, value));
	else
		escape_json(out, OidOutputFunctionCall(output, value));
}

/*
 * Run a catalog query. The parameters arrive as text, as they do on the wire, so their types
 * are inferred the way Parse infers them and each value goes through its type's input function.
 */
static void
query_need(void *arg, StringInfo out)
{
	QueryNeed  *need = (QueryNeed *) arg;
	Described	d;
	Datum	   *values;
	char	   *nulls;
	int			rc;
	uint64		row;
	int			col;

	describe_statement(need->sql, &d);
	if ((size_t) d.nparams != need->nparams)
		ereport(ERROR,
				(errcode(ERRCODE_PROTOCOL_VIOLATION),
				 errmsg("the statement takes %d parameters and %zu were supplied", d.nparams, need->nparams)));
	values = palloc(sizeof(Datum) * (d.nparams + 1));
	nulls = palloc(d.nparams + 1);
	for (col = 0; col < d.nparams; col++)
	{
		Oid			input;
		Oid			ioparam;

		getTypeInputInfo(d.param_types[col], &input, &ioparam);
		nulls[col] = need->params[col] == NULL ? 'n' : ' ';
		values[col] = need->params[col] == NULL ? (Datum) 0 : OidInputFunctionCall(input, (char *) need->params[col], ioparam, -1);
	}

	if (SPI_connect() != SPI_OK_CONNECT)
		elog(ERROR, "reylo: SPI_connect failed");
	rc = SPI_execute_with_args(need->sql, d.nparams, d.param_types, values, nulls, true, 0);
	if (rc != SPI_OK_SELECT)
		ereport(ERROR,
				(errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
				 errmsg("a catalog query is a SELECT: %s", SPI_result_code_string(rc))));
	appendStringInfoString(out, "{\"rows\":[");
	for (row = 0; row < SPI_processed; row++)
	{
		if (row > 0)
			appendStringInfoChar(out, ',');
		appendStringInfoChar(out, '[');
		for (col = 0; col < SPI_tuptable->tupdesc->natts; col++)
		{
			bool		isnull;
			Datum		value = SPI_getbinval(SPI_tuptable->vals[row], SPI_tuptable->tupdesc, col + 1, &isnull);

			if (col > 0)
				appendStringInfoChar(out, ',');
			datum_json(out, value, isnull, SPI_gettypeid(SPI_tuptable->tupdesc, col + 1));
		}
		appendStringInfoChar(out, ']');
	}
	appendStringInfoString(out, "]}");
	SPI_finish();
}

/* ------------------------------------------------------------------------------------------
 * Errors stay on this side of the engine
 * ------------------------------------------------------------------------------------------ */

/* The error a need ran into that is not the engine's to swallow; thrown again by rethrow_kept(). */
static ErrorData *kept_error = NULL;

/*
 * Whether an error is the statement's own, which the same statement over the same schema raises
 * again: the rule of every host of the engine (engine/native/src/server_errors.rs). Any other, a
 * cancel or a deadlock or a refused allocation, says something of the moment and ends the analysis.
 */
static bool
statement_error(int sqlerrcode)
{
	switch (ERRCODE_TO_CATEGORY(sqlerrcode))
	{
		case ERRCODE_FEATURE_NOT_SUPPORTED:
		case ERRCODE_DATA_EXCEPTION:
		case ERRCODE_INVALID_SCHEMA_NAME:
		case ERRCODE_SYNTAX_ERROR_OR_ACCESS_RULE_VIOLATION:
		case ERRCODE_PROGRAM_LIMIT_EXCEEDED:
			return sqlerrcode != ERRCODE_DUPLICATE_PSTATEMENT;
		default:
			return sqlerrcode == ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE;
	}
}

/*
 * Run one need in a subtransaction and answer with its JSON, with {"error":…} when the server
 * refused it, or with NULL when the engine has to stop (see kept_error).
 */
static const char *
guarded(void (*need) (void *arg, StringInfo out), void *arg)
{
	MemoryContext caller = CurrentMemoryContext;
	ResourceOwner owner = CurrentResourceOwner;
	volatile bool in_subtransaction = false;
	char	   *volatile answer = NULL;

	if (kept_error != NULL)
		return NULL;
	PG_TRY();
	{
		StringInfoData out;

		initStringInfo(&out);
		BeginInternalSubTransaction(NULL);
		in_subtransaction = true;
		MemoryContextSwitchTo(caller);
		need(arg, &out);
		ReleaseCurrentSubTransaction();
		in_subtransaction = false;
		MemoryContextSwitchTo(caller);
		CurrentResourceOwner = owner;
		answer = out.data;
	}
	PG_CATCH();
	{
		ErrorData  *edata;

		MemoryContextSwitchTo(caller);
		edata = CopyErrorData();
		FlushErrorState();
		if (in_subtransaction)
			RollbackAndReleaseCurrentSubTransaction();
		MemoryContextSwitchTo(caller);
		CurrentResourceOwner = owner;
		if (!statement_error(edata->sqlerrcode))
		{
			kept_error = edata;
			answer = NULL;
		}
		else
		{
			StringInfoData out;

			initStringInfo(&out);
			appendStringInfoString(&out, "{\"error\":{\"message\":");
			escape_json(&out, edata->message ? edata->message : "unknown error");
			appendStringInfo(&out, ",\"code\":\"%s\"", unpack_sql_state(edata->sqlerrcode));
			if (edata->cursorpos > 0)
				appendStringInfo(&out, ",\"position\":%d", edata->cursorpos);
			appendStringInfoString(&out, "}}");
			FreeErrorData(edata);
			answer = out.data;
		}
	}
	PG_END_TRY();
	return answer;
}

static void
rethrow_kept(void)
{
	if (kept_error != NULL)
	{
		ErrorData  *edata = kept_error;

		kept_error = NULL;
		ReThrowError(edata);
	}
}

static JsonbValue *
member(Jsonb *object, const char *name)
{
	JsonbValue	key;

	key.type = jbvString;
	key.val.string.val = (char *) name;
	key.val.string.len = strlen(name);
	return findJsonbValueFromContainer(&object->root, JB_FOBJECT, &key);
}

/* ------------------------------------------------------------------------------------------
 * The engine's process
 * ------------------------------------------------------------------------------------------ */

/* The engine's process while an analysis runs, and this backend's end of the socket to it. */
static pid_t engine_pid = 0;
static int	engine_socket = -1;

/* Ends the engine's process, if it is still there, and waits for it. */
static void
end_engine(void)
{
	if (engine_socket >= 0)
	{
		close(engine_socket);
		ReleaseExternalFD();
		engine_socket = -1;
	}
	if (engine_pid > 0)
	{
		kill(engine_pid, SIGKILL);
		while (waitpid(engine_pid, NULL, 0) < 0 && errno == EINTR)
			;
		engine_pid = 0;
	}
}

/* A session that ends while an analysis runs, by FATAL among others, ends the engine too. */
static void
end_engine_at_exit(int code, Datum arg)
{
	end_engine();
}

/*
 * Fork the engine's process. It is the analysis's alone and calls nothing of Postgres's: it blocks
 * every signal (a shutdown signals the backend's whole process group), dies with the backend, and
 * ends with _exit(), which runs none of the backend's exit callbacks.
 */
static void
start_engine(const char *sql)
{
	static bool registered = false;
	pid_t		backend = getpid();
	int			sockets[2];
	int			flags;

	if (!registered)
	{
		on_proc_exit(end_engine_at_exit, (Datum) 0);
		registered = true;
	}
	ReserveExternalFD();
	ReserveExternalFD();
	if (socketpair(AF_UNIX, SOCK_STREAM, 0, sockets) != 0)
	{
		ReleaseExternalFD();
		ReleaseExternalFD();
		ereport(ERROR,
				(errcode_for_socket_access(),
				 errmsg("could not create a socket for the analysis engine: %m")));
	}
	engine_pid = fork();
	if (engine_pid == 0)
	{
		sigset_t	all;

		sigfillset(&all);
		sigprocmask(SIG_SETMASK, &all, NULL);
#ifdef __linux__
		prctl(PR_SET_PDEATHSIG, SIGKILL);
		if (getppid() != backend)
			_exit(1);
#endif
		close(sockets[0]);
		_exit(pgreylo_engine(sockets[1], sql));
	}
	close(sockets[1]);
	ReleaseExternalFD();
	engine_socket = sockets[0];
	if (engine_pid < 0)
	{
		int			error = errno;

		engine_pid = 0;
		end_engine();
		errno = error;
		ereport(ERROR,
				(errcode(ERRCODE_INSUFFICIENT_RESOURCES),
				 errmsg("could not start the analysis engine: %m")));
	}
	flags = fcntl(engine_socket, F_GETFL);
	if (flags < 0 || fcntl(engine_socket, F_SETFL, flags | O_NONBLOCK) != 0)
		ereport(ERROR,
				(errcode_for_socket_access(),
				 errmsg("could not set the analysis engine's socket to nonblocking: %m")));
}

/* Wait for the engine's socket, taking a cancel or a shutdown meanwhile. */
static void
engine_wait(int event)
{
	(void) WaitLatchOrSocket(MyLatch, WL_LATCH_SET | WL_EXIT_ON_PM_DEATH | event, engine_socket, -1L, PG_WAIT_EXTENSION);
	ResetLatch(MyLatch);
	CHECK_FOR_INTERRUPTS();
}

/* Read n bytes from the engine; false where it has gone. */
static bool
engine_read(char *at, size_t n)
{
	while (n > 0)
	{
		ssize_t		got = read(engine_socket, at, n);

		if (got > 0)
		{
			at += got;
			n -= got;
		}
		else if (got == 0)
			return false;
		else if (errno == EAGAIN || errno == EWOULDBLOCK)
			engine_wait(WL_SOCKET_READABLE);
		else if (errno != EINTR)
			return false;
	}
	return true;
}

/* Write n bytes to the engine; false where it has gone. */
static bool
engine_write(const char *at, size_t n)
{
	while (n > 0)
	{
		ssize_t		sent = write(engine_socket, at, n);

		if (sent >= 0)
		{
			at += sent;
			n -= sent;
		}
		else if (errno == EAGAIN || errno == EWOULDBLOCK)
			engine_wait(WL_SOCKET_WRITEABLE);
		else if (errno != EINTR)
			return false;
	}
	return true;
}

/* The engine's next frame, NUL-terminated; NULL where it has gone. */
static char *
engine_frame(uint32 *length)
{
	uint32		n;
	char	   *frame;

	if (!engine_read((char *) &n, sizeof(n)))
		return NULL;
	if (n == 0 || n >= MaxAllocSize)
		ereport(ERROR,
				(errcode(ERRCODE_INTERNAL_ERROR),
				 errmsg("reylo: the analysis engine sent a frame of %u bytes", n)));
	frame = palloc(n + 1);
	if (!engine_read(frame, n))
		return NULL;
	frame[n] = '\0';
	*length = n;
	return frame;
}

static bool
engine_reply(const char *reply)
{
	uint32		n = strlen(reply);

	return engine_write((const char *) &n, sizeof(n)) && engine_write(reply, n);
}

/* The engine's process ended before its answer: what ended it, as the statement's error. */
static void
engine_gone(void)
{
	int			status = 0;

	if (engine_pid > 0)
	{
		while (waitpid(engine_pid, &status, 0) < 0 && errno == EINTR)
			;
		engine_pid = 0;
	}
	if (WIFEXITED(status) && WEXITSTATUS(status) == ENGINE_OUT_OF_MEMORY)
		ereport(ERROR,
				(errcode(ERRCODE_OUT_OF_MEMORY),
				 errmsg("out of memory"),
				 errdetail("The analysis of the statement needed more than this session may have.")));
	/*
	 * SIGKILL is what the kernel sends a process it ends for want of memory, the machine's or its cgroup's, and it
	 * chooses the largest: an engine past its session's share. A hard CPU time limit ends one the same way, which the
	 * detail names. This module sends one only from end_engine, which reaps the process itself.
	 */
	if (WIFSIGNALED(status) && WTERMSIG(status) == SIGKILL)
		ereport(ERROR,
				(errcode(ERRCODE_OUT_OF_MEMORY),
				 errmsg("out of memory"),
				 errdetail("The analysis engine's process was killed by SIGKILL, as the kernel kills one when memory runs out, or at a hard CPU time limit.")));
	if (WIFSIGNALED(status))
		ereport(ERROR,
				(errcode(ERRCODE_INTERNAL_ERROR),
				 errmsg("reylo: the analysis engine was ended by signal %d: %s", WTERMSIG(status), pg_strsignal(WTERMSIG(status)))));
	ereport(ERROR,
			(errcode(ERRCODE_INTERNAL_ERROR),
			 errmsg("reylo: the analysis engine ended without an answer")));
}

/* A catalog query's frame: Q, the query and a NUL, then each parameter, n for NULL or v, its text and a NUL. */
static const char *
query_frame(char *frame, uint32 length)
{
	char	   *end = frame + length;
	char	   *at = frame + 1;
	const char **params;
	QueryNeed	need;

	need.sql = at;
	at += strlen(at) + 1;
	params = palloc(sizeof(char *) * (end - at + 1));
	need.nparams = 0;
	while (at < end)
	{
		if (*at == 'n')
		{
			params[need.nparams++] = NULL;
			at++;
		}
		else if (*at == 'v')
		{
			params[need.nparams++] = ++at;
			at += strlen(at) + 1;
		}
		else
			ereport(ERROR,
					(errcode(ERRCODE_INTERNAL_ERROR),
					 errmsg("reylo: the analysis engine sent a parameter this does not read")));
	}
	need.params = params;
	return guarded(query_need, &need);
}

/* ------------------------------------------------------------------------------------------
 * SQL functions
 * ------------------------------------------------------------------------------------------ */

/* An error in the text handed to reylo.describe points into that text, not the calling query. */
static void
describe_error_context(void *arg)
{
	int			position = geterrposition();

	if (position > 0)
	{
		errposition(0);
		internalerrposition(position);
		internalerrquery((const char *) arg);
	}
}

PG_FUNCTION_INFO_V1(reylo_describe);
Datum
reylo_describe(PG_FUNCTION_ARGS)
{
	char	   *sql = text_to_cstring(PG_GETARG_TEXT_PP(0));
	ErrorContextCallback context;
	Described	d;
	StringInfoData out;

	context.callback = describe_error_context;
	context.arg = sql;
	context.previous = error_context_stack;
	error_context_stack = &context;
	describe_statement(sql, &d);
	error_context_stack = context.previous;

	initStringInfo(&out);
	described_json(&out, &d, true);
	PG_RETURN_DATUM(DirectFunctionCall1(jsonb_in, CStringGetDatum(out.data)));
}

PG_FUNCTION_INFO_V1(reylo_analyze);
Datum
reylo_analyze(PG_FUNCTION_ARGS)
{
	text	   *query = PG_GETARG_TEXT_PP(0);
	MemoryContext caller = CurrentMemoryContext;
	MemoryContext needs;
	char	   *sql;
	char	   *volatile response = NULL;
	int			nest;
	Jsonb	   *answer;
	JsonbValue *found;

	if (VARSIZE_ANY_EXHDR(query) > MAX_STATEMENT)
		ereport(ERROR,
				(errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
				 errmsg("the statement is longer than reylo.analyze reads"),
				 errdetail("It is %zu bytes, and the limit is %d.", (size_t) VARSIZE_ANY_EXHDR(query), MAX_STATEMENT)));
	/* A catalog query that calls it again, through a function. */
	if (engine_pid != 0)
		ereport(ERROR,
				(errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
				 errmsg("reylo.analyze can't run inside another analysis")));
	sql = text_to_cstring(query);

	/*
	 * The planner prices some of the engine's catalog queries above jit_above_cost, and compiling
	 * them takes seconds where running them takes milliseconds.
	 */
	nest = NewGUCNestLevel();
	(void) set_config_option("jit", "off", PGC_USERSET, PGC_S_SESSION, GUC_ACTION_SAVE, true, 0, false);
	needs = AllocSetContextCreate(caller, "reylo.analyze", ALLOCSET_DEFAULT_SIZES);
	kept_error = NULL;
	PG_TRY();
	{
		start_engine(sql);
		for (;;)
		{
			uint32		length;
			char	   *frame;
			const char *reply;

			MemoryContextReset(needs);
			MemoryContextSwitchTo(needs);
			if ((frame = engine_frame(&length)) == NULL)
				engine_gone();
			if (frame[0] == 'A')
			{
				response = MemoryContextStrdup(caller, frame + 1);
				break;
			}
			if (frame[0] == 'D')
				reply = guarded(describe_need, frame + 1);
			else if (frame[0] == 'Q')
				reply = query_frame(frame, length);
			else
				ereport(ERROR,
						(errcode(ERRCODE_INTERNAL_ERROR),
						 errmsg("reylo: the analysis engine sent a frame this does not read")));
			if (reply == NULL)
				break;
			if (!engine_reply(reply))
				engine_gone();
		}
	}
	PG_FINALLY();
	{
		MemoryContextSwitchTo(caller);
		end_engine();
#ifdef __GLIBC__
		/*
		 * Planning and running the engine's catalog queries takes this backend tens of megabytes,
		 * which malloc keeps for the life of the session.
		 */
		malloc_trim(0);
#endif
	}
	PG_END_TRY();
	AtEOXact_GUC(true, nest);
	rethrow_kept();
	MemoryContextDelete(needs);
	if (response == NULL)
		elog(ERROR, "reylo: the analysis stopped without an error");

	answer = DatumGetJsonbP(DirectFunctionCall1(jsonb_in, CStringGetDatum(response)));
	if ((found = member(answer, "analysis")) != NULL)
		PG_RETURN_JSONB_P(JsonbValueToJsonb(found));
	found = member(answer, "error");
	ereport(ERROR,
			(errcode(ERRCODE_INTERNAL_ERROR),
			 errmsg("reylo: %s", found == NULL ? response : pnstrdup(found->val.string.val, found->val.string.len))));
}

/* {"extension":"0.1.0","engine":"0.12.0"} */
PG_FUNCTION_INFO_V1(reylo_version);
Datum
reylo_version(PG_FUNCTION_ARGS)
{
	PG_RETURN_DATUM(DirectFunctionCall1(jsonb_in, CStringGetDatum(psprintf("{\"extension\":\"%s\",\"engine\":\"%s\"}", REYLO_EXTENSION_VERSION, pgreylo_version()))));
}
