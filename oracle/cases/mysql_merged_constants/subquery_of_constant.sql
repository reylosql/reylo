select d.id, d.m from (select u.id, (select z.v from posts where id = 1) as m from users u left join (select user_id, 1 + 1 as v from posts) z on z.user_id = u.id + 100) d where d.m is not null
