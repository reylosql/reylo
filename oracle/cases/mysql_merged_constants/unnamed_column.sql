select u.id, `1 + 1` as m from users u left join (select user_id, 1 + 1 from posts) p on p.user_id = u.id where `1 + 1` is not null
