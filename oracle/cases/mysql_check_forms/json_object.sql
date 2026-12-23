select json_object('at', published_at, 'status', status) as doc from posts where status = 'published'
