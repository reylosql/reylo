select k.id from (select json_value('{"key":"A"}', '$.key' returning ci_text)) v(code)
join codes k on v.code = k.code
