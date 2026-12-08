const snap = await db.collection('rooms').doc('a').get({ expand: true });
