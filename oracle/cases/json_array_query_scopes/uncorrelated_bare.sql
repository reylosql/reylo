select d.n from (select count(json_array(select id from items)) as n from holdings) d
