select labels, tags, json_build_object('labels', labels, 'tags', tags) as j from array_texts
