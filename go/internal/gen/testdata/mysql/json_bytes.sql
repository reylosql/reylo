select coalesce(avatar, email) as code, json_object('code', coalesce(avatar, email)) as doc
from users
where id = :id
