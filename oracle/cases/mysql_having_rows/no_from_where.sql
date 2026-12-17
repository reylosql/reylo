select sum(1) as n, json_arrayagg(1) as j from dual where false
