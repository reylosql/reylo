select u.id, p.user_id, p.m from users u left join (select user_id, isnull(title) as m from posts) p on p.user_id = u.id where p.m is not null
