select j->>'$.name' as n from docs where j->>'$.name' is not null or a is null
