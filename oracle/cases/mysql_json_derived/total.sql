select d.doc from (select json_object('n', count(*), 'last', max(created_at)) as doc from posts where score > 1000) d
