select p.id, p.title, p.status, p.tags, p.score, u.name as author
from posts p
left join users u on u.id = p.user_id
where p.user_id = coalesce(:user_id::nullable(bigint), p.user_id)
order by p.id
