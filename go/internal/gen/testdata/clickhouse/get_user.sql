-- One user, by id.
select id, email, name, bio, role, tags, balance, score, ratio, active, uid, ip, host, born, joined, created_at, seen_at, code, attributes, tiny, small, huge, wide
from users
where id = {id:UInt64}
limit 1
