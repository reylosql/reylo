select max(v.x) as m, json_agg(v.x) as j from (values (1)) v (x) full join drafts d on false
