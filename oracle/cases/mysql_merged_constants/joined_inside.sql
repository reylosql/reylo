select p.id, p.m from (select u.id, x.m from users u left join (select user_id, 1 + 1 as m from posts) x on x.user_id = u.id) p where p.m is not null
