select if(id = ?, json_object('id', id), json_object('tag', tag)) as doc from entries
