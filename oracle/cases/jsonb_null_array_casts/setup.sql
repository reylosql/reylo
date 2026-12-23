-- From PostgreSQL 18 a JSON null cast to a number or a boolean is NULL. An array cast to jsonb[]
-- holds jsonb values whatever it was built from, so text that spells a JSON null is NULL in a
-- later cast to int[], where text cast to int[] itself is a number or an error.
create domain doc as jsonb;
create domain docs_of as doc;
create domain whole as int;
create table readings (
  id int primary key,
  raw text not null check (raw in ('null', '1')),
  raws text[] not null check (array_position(raws, null) is null and raws <@ array['null', '1']),
  ids int[] not null check (array_position(ids, null) is null),
  digits text not null check (digits in ('1', '2')),
  docs jsonb[] not null check (array_position(docs, null) is null and docs <@ array['null'::jsonb, '1'::jsonb])
);
insert into readings values (1, 'null', '{"null",1}', '{1}', '1', array['null'::jsonb]), (2, '1', '{1}', '{2}', '2', array['1'::jsonb]);
