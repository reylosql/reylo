-- What JSON holds otherwise than as a column's text: a row whose fields the analysis can't read, as one a
-- write in a WITH query returns, an object of any keys; and a catalog's vector, a list.
create table events (id bigint primary key, kind text not null, at timestamptz not null, note text);
