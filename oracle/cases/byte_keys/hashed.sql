select owner from tokens where hash = sha256(convert_to(:token, 'UTF8'))
