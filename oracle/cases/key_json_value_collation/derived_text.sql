select k.id from (select json_value('{"key":"A"}', '$.key' returning text)) v(code)
join codes k on v.code = k.code
