-- Rows a write returns that its target need not hold: through a view filtered on a column, a view of
-- that view, a view whose INSTEAD OF trigger writes NULLs and values its CHECKs refuse, and a table
-- whose INSTEAD rules return such a row. Every column, expression and JSON value read from them is as
-- the write returns it, and a value of another relation, or of a write to a plain table, keeps its types.
create table t (id int primary key, tag text not null check (tag in ('a', 'b')), qty bigint check (qty >= 0), score numeric not null check (score not in ('NaN', 'Infinity', '-Infinity')), tags text[] not null check (array_position(tags, null) is null));
insert into t values (1, 'a', 5, 1, '{x}');
create table t2 (id int primary key, v int not null);
insert into t2 values (1, 1), (2, 2);
create view tw as select id, tag, qty, score, tags from t where qty is not null;
create view tww as select id, tag, qty, score, tags from tw where id > 0;
create view tt as select id, tag, qty, score, tags from t;
create function tt_trig() returns trigger language plpgsql as $$ begin if tg_op = 'DELETE' then return old; end if; new.tag := null; new.qty := -1; new.score := 'NaN'; new.tags := '{NULL}'; return new; end $$;
create trigger tt_i instead of insert or update or delete on tt for each row execute function tt_trig();
create table r (id int primary key, tag text not null check (tag in ('a', 'b')), qty bigint check (qty >= 0), score numeric not null check (score not in ('NaN', 'Infinity', '-Infinity')), tags text[] not null check (array_position(tags, null) is null));
insert into r values (1, 'a', 5, 1, '{x}');
create table r_log (id int, tag text, qty bigint, score numeric, tags text[]);
create rule r_ins as on insert to r do instead insert into r_log values (new.id, null, -1, 'NaN', '{NULL}') returning r_log.*;
create rule r_upd as on update to r do instead insert into r_log values (new.id, null, -1, 'NaN', '{NULL}') returning r_log.*;
create table p (id int not null, qty bigint, tag text not null) partition by range (id);
create table p1 partition of p for values from (minvalue) to (maxvalue);
create view pv as select id, qty, tag from p where qty is not null;
