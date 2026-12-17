select u.id, p.user_id, p.m, w.id as w from users u left join (select user_id, 1 + 1 as m from posts) p on p.user_id = u.id join users w on w.id = p.m
