with u as (select 1 as k union all select 2) select c.title from users s, lateral (select d.title from (select p.title, p.user_id from posts p) d where d.user_id = s.id) c
