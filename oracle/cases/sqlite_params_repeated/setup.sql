-- A parameter may be written more than once, as `:name`, `@name`, `$name` or `?n` (a bare `?`
-- takes the next number, so `?1` after it names it again). SQLite types each use on its own, and
-- every use must come out with the same type and take null alike, or the statement is an error at
-- the use that differs. A value the statement reads twice may still be selected once in a WITH.
create table users (id integer primary key, name text not null, email text, age integer);
