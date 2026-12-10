select (select p.d from other e where p.d = 'k' order by json_arrayagg(e.a returning jsonb)) as x from docs p
