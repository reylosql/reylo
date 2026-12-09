-- One user, by id.
select id, email, name, bio, role, tags, balance, score, ratio, active, avatar, born, created_at, seen_at, wake, prefs, joined, tiny, small, medium, big_un
from users
where id = :id
