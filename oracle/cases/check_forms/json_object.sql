select json_build_object('at', published_at, 'status', status) as doc from posts where status = 'published'
