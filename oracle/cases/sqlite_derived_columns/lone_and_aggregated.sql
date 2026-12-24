select max(d.v) as m, (select d.v) as lone, json_group_array(d.v) as doc from (select qty as v from invoices) d
