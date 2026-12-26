select id from jobs where queue = :queue and state in ('ready', 'running')
