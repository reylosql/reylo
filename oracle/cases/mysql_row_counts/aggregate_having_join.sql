select max(u.age) as top, count(*) as n from users u join posts p on p.user_id = u.id having n > 1
