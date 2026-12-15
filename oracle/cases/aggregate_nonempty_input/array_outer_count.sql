select v.x, array(select max(d.id) from drafts d having count(v.x) > 0) as m from (values (1)) v (x) group by v.x
