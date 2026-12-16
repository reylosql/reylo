select u.id, p.user_id, p.m from users u left join (select user_id, 2 as m from posts) p on p.user_id = u.id where u.id = p.m
