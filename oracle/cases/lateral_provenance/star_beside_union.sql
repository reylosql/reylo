with u as (select 1 as k union all select 2) select c.* from users s, lateral (select p.id, p.title from posts p where p.user_id = s.id) c
