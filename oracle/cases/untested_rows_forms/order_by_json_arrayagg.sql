select o.x from docs p cross join lateral (select p.d as x from other e where p.d = 'k' order by json_arrayagg(e.a returning jsonb)) o
