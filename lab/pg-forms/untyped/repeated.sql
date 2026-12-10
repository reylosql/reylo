select id, name from pgf_users
where name like :q::text or id = :q::int
