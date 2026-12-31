select distinct d.doc from (select json_object('role', role) as doc from users) d
