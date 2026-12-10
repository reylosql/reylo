select array(select p.d from other e where p.d = 'k' order by json_arrayagg(e.a returning jsonb)) as xs from docs p
