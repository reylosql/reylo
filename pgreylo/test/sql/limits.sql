-- A statement the analysis can't take is an ordinary error, and the session goes on.
SELECT reylo.analyze('select ''' || repeat('x', 1024 * 1024) || ''' as x');
SELECT reylo.analyze('select id from lt_missing') ->> 'cardinality' AS still_here;

-- A cancel reaches an analysis, and a setting the analysis changes is back after it.
SET statement_timeout = '1ms';
\set VERBOSITY terse
SELECT reylo.analyze('select relname from pg_class');
RESET statement_timeout;
SET jit = on;
SELECT reylo.analyze('select 1 as one') ->> 'cardinality' AS cardinality;
SHOW jit;

DROP EXTENSION reylo;
