select u.id, listed.user_id, m from users u left join listed on listed.user_id = u.id where m is not null
