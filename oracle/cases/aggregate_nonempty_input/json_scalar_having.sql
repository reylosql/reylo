select json_build_object('s', sum(id), 'hi', max(id), 'every', bool_and(id > 0)) as j from customers having count(*) > 0
