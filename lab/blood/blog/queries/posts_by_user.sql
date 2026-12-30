select p.id, p.user_id, p.title, p.status, p.tags, u.name as author
from posts p
join users u on u.id = p.user_id
where p.user_id = :user_id
order by p.id
