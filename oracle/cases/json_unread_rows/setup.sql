-- A row whose fields the analysis can't read, as one a write in a WITH query returns: an object of any
-- keys inside JSON, where a column of it is text.
create table events (id bigint primary key, kind text not null, at timestamptz not null, note text);
