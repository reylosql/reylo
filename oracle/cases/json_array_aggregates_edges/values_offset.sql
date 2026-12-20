select json_arrayagg(s.n) as ns from (select 1 as n offset 1) s
