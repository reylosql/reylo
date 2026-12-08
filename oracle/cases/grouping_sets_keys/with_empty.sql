select initiator_id from interceptions group by grouping sets ((initiator_id, model), (initiator_id), ())
