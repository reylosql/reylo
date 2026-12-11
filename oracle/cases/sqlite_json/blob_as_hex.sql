select json_object('id', id, 'cover', hex(cover), 'meta', jsonb_object('n', id)) as doc
from posts
