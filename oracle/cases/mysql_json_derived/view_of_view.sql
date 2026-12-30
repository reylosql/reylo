select u.id, c.card from users u left join cards c on c.user_id = u.id
