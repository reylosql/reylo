select id from amounts where whole > :whole and part < :part and note = :note and whole + :step > 0
