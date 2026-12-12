if (window !== window.top) {
  // Embedded content cannot borrow the server page's browser capture permissions.
  const block = (target, name, value) => {
    Object.defineProperty(target, name, { value, writable: false, configurable: false });
  };
  const deny = () => Promise.reject(new DOMException('Microphone access belongs to the Minarbot page.', 'NotAllowedError'));
  const media = navigator.mediaDevices;
  if (media) {
    for (const name of ['getUserMedia', 'getDisplayMedia']) {
      block(media, name, deny);
      block(Object.getPrototypeOf(media), name, deny);
    }
  }
  for (const name of ['getUserMedia', 'webkitGetUserMedia', 'mozGetUserMedia']) {
    if (name in navigator) {
      block(navigator, name, undefined);
      block(Object.getPrototypeOf(navigator), name, undefined);
    }
  }
}
