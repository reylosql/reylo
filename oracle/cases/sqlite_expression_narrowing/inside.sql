select upper(j->>'$.name') as u from docs where j->>'$.name' like 'a%'
