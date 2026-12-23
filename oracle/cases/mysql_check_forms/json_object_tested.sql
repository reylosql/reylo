select json_object('at', published_at, 'status', status) as doc from posts where published_at is not null
