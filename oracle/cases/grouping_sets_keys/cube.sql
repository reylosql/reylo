select initiator_id, model from interceptions group by cube (initiator_id, model)
