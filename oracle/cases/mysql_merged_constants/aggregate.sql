select u.id, p.user_id, p.n from users u left join (select user_id, count(*) as n from posts group by user_id) p on p.user_id = u.id where p.n > 0
