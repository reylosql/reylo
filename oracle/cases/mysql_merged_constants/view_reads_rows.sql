select u.id, c.user_id, c.size from users u left join counted c on c.user_id = u.id where c.size > 0
