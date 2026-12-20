select d.n from (select count(json_array(select i.id from items i)) as n from holdings h) d
