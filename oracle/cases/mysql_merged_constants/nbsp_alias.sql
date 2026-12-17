select u.id, ` v` from users u left join (select user_id, 1 + 1 as ` v` from posts) p on p.user_id = u.id where ` v` is not null
