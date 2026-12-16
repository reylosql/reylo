with u as (select 1 as k union all select 2) select c.title from users s, lateral (select p.title from users z left join posts p on p.user_id = z.id where z.id = s.id) c
