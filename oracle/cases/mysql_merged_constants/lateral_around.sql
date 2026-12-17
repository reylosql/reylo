select u.id, x.m from users u left join (select user_id, 1 + 1 as k from posts) s on s.user_id = u.id join lateral (select s.k as m from users where id = 1) x on true where x.m is not null
