select j->>'$.name' as n from docs where j->>'$.name' = 'a' or j->>'$.name' = 'b'
