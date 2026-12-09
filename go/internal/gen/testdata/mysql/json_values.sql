select json_object('balance', balance, 'tags', tags, 'avatar', avatar, 'score', score, 'wake', wake, 'created', created_at) as doc
from users
where id = :id
