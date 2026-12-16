select u.id, p.id as post from users u left join posts p on p.user_id = u.id where is_ipv4(p.n) is not null
