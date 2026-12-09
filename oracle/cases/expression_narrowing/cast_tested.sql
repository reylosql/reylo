select (j->>'n')::int as n from docs where (j->>'n')::int > 0
