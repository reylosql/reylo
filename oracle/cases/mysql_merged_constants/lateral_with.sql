select u.id, p.user_id, p.m from users u left join lateral (with x as (select user_id, name as m from posts) select user_id, x.m from x) p on p.user_id = u.id where p.m is not null
