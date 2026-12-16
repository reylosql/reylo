select u.id, p.user_id, p.m from users u left join (select user_id, user_id + 1 as m from posts) p on p.user_id = u.id where p.m is not null
