select p.id, p.n from posts p where is_ipv4(p.n) is not null
