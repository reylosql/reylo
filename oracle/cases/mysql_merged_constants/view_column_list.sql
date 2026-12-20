select u.id, l.user_id, l.m from users u left join listed l on l.user_id = u.id where l.m is not null
