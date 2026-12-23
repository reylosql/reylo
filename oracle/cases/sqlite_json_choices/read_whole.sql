with picked as (select id, case when id % 2 = 1 then json_object('a', id) else json_array(email) end as doc from users)
select p.doc, (select doc from picked q where q.id = p.id) as again, s.item from picked p join shaped s using (id)
