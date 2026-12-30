-- `to_json` and `to_jsonb` write one value as `json_build_object` writes a field, and give NULL for a NULL, where a
-- field is JSON's null. An array stays JSON of no shape, at any depth: its type says nothing of how many
-- dimensions it has, and either function is how a statement reads one of several.
create type mood as enum ('low', 'high');
create table things (id int primary key, big bigint not null, tags text[] not null, scores int[], grid int[] not null, title text not null, note text, mood mood not null, at timestamptz not null, price numeric not null, ok boolean, doc jsonb not null, raw json);
insert into things values (1, 9007199254740993, '{a,b}', '{1,null}', '{{1,2},{3,4}}', 't', null, 'low', '2026-01-02', 1.50, null, 'null', null), (2, 2, '{}', null, '{}', 'u', 'n', 'high', '2026-01-02', 2, true, '{"a": 1}', '[1]');
