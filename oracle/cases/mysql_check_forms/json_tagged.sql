select json_object('type', 'post', 'at', published_at) as doc from posts where status = 'published'
