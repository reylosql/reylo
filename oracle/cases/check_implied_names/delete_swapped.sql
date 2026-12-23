delete from tb as ta using ta as tb where ta.id = tb.id and ta.kind = 'service' returning ta.name
