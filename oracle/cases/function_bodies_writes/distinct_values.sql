select distinct v from (select add_id('z' || i.id, 1) as v from items i) d
