select json_group_array(json_object('at', published_at)) as docs from posts where status = 'published'
