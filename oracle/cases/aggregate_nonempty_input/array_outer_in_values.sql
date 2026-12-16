select array(select max(c.id) from (values (1)) v (x)) as m from customers c
