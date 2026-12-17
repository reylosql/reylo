with p as (select user_id, 1 + 1 as m from posts) select u.id, p.user_id, p.m from users u left join p on p.user_id = u.id where p.m is not null
