select json_agg(json_build_object('id', id, 'tier', tier)) as j from customers having count(*) > 0
