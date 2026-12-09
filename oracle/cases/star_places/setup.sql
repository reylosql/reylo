-- A `*` in a select list, a RETURNING list or a VALUES row is as many columns as it expands to,
-- none at all included: what a later target builds, reads or proves is the column it lands in,
-- never an earlier one of its name or place.
create table dags (id bigint primary key, inserted_at timestamptz not null, payload jsonb);
create table dag_tasks (dag_id bigint not null references dags, task_id bigint not null);
create table docs (payload jsonb not null, note text);
create table nothing ();
create type empty as ();
create type pair as (x text, y text);
create function dag_docs() returns setof docs language sql as $$ select * from docs $$;
