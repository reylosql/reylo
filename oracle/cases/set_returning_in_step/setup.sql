-- Set-returning calls the select list's run in step with: in ORDER BY, DISTINCT ON, GROUP BY and a window, a function of a user's, a built-in's name a user also defined, a call under a cast, and a subquery's own.
create function two() returns setof int language sql as 'select 1 union all select 2';
create function lower(integer) returns setof text language sql as $$select 'a' union all select 'b'$$;
