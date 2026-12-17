-- A table of the same name in another schema leaves a bare read of the search path's table its own.
with u as (select id from other.users union all select 2) select c.name from posts s, lateral (select name from users x where x.id = s.user_id) c
