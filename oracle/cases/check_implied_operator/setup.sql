-- A user's `<>` over varchar is an exact match for a varchar column and a string, so a CHECK on
-- such a column calls it, and it need not be the negation of the built-in `=` a WHERE calls.
create function vc_always(varchar, varchar) returns boolean language sql immutable as $$ select true $$;
create operator <> (leftarg = varchar, rightarg = varchar, function = vc_always);
create table vo (id int primary key, kind varchar(10) not null, name text, constraint vo_name check (kind <> 'service' or name is not null));
insert into vo values (1, 'service', null);
