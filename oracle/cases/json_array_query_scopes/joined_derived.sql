select d.n from (select count(json_array(select i.kind from items i join docs k on k.id = i.id and i.owner_id = h.owner_id)) as n from holdings h) d
