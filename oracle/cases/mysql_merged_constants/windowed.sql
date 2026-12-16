select u.id, p.user_id, p.m from users u left join (select user_id, row_number() over (partition by user_id order by id) as m from posts) p on p.user_id = u.id where p.m = 1
