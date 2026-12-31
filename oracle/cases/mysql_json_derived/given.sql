select d.doc from (select json_object('id', id, 'given', :given) as doc from posts) d
