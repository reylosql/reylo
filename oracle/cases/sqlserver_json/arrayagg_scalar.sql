select u.id, json_object('scores':(select json_arrayagg(p.score order by p.id)
                                  from posts p where p.user_id = u.id)) as doc
from users u
