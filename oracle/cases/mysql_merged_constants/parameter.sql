select u.id, p.user_id, p.m from users u left join (select user_id, cast(:m as signed) as m from posts) p on p.user_id = u.id where p.m > 0
