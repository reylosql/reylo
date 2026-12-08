select i.initiator_id from interceptions i join users u on u.id = i.initiator_id group by grouping sets ((i.initiator_id), (u.id))
