select u.id, p.user_id, p.day from users u left join (select user_id, coalesce(nullif(title, 'b'), '2020-01-01') as day from posts) p on p.user_id = u.id where year(p.day) = 2020
