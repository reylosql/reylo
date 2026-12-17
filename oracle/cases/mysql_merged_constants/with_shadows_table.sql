with posts as (select user_id, 2 as m from posts) select u.id, p.user_id, p.m from users u left join posts p on p.user_id = u.id where u.id = p.m
