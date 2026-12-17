select json_build_object('value', one) as doc from (select (select * from (values (7)) v(one))) one
