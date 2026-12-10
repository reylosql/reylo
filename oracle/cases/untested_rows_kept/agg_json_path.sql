select array_agg(j ->> 'n') as xs from docs where j ->> 'n' is not null
