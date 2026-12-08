-- A set-returning built-in of one column that is never NULL is never NULL in a select list, but beside another one that runs longer.
create table docs (j jsonb not null, a text not null);
