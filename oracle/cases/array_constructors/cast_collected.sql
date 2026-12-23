select ARRAY[tags]::varchar[] as wrapped, ARRAY[tags, tags]::text[] as twice from jobs
