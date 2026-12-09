select j->>'$.name' as n from docs where j->>'$.Name' is not null
