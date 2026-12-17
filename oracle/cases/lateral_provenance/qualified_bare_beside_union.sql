with u as (select 1 as k union all select 2) select c.title from users s, lateral (select title from public.posts where user_id = s.id) c
