select u.id, p.user_id, p.`1 + 1` as m from users u left join (select posts.*, 1 + 1 from posts) p on p.user_id = u.id where p.`1 + 1` is not null
