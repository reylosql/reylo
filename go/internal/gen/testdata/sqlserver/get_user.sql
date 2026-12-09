-- One user, by id.
select id, uid, email, name, bio, active, balance, wallet, score, ratio, tiny, small, big, avatar, born, created_at, seen_at, legacy
from users
where id = :id
