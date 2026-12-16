-- Set-returning calls that run in step with the select list's: a function of a user's, a user's overload of a built-in's name, a call under a cast, and one in a WINDOW clause.
create function two() returns setof int language sql as 'select 1 union all select 2';
create function lower(integer) returns setof text language sql as $$select 'a' union all select 'b'$$;
