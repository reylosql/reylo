select u.id, p.user_id, p.m from users u left join lateral (select user_id, x.m from (select user_id, name as m from posts) x) p on p.user_id = u.id where p.m is not null
