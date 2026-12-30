select n, n->'$.amount' as amount, n->'$.key' as `key` from wide
