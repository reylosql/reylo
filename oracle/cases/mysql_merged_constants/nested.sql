select u.id, p.user_id, p.m from users u left join (select * from (select user_id, 1 + 1 as m from posts) x) p on p.user_id = u.id where p.m is not null
