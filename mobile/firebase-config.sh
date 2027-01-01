# Sourced by build-ios.sh and build-android.sh: the Firebase config of the app (GoogleService-Info.plist and google-services.json),
# kept out of the public repository like the signing key. MA_FIREBASE_DIR, else ~/.config/master-agent/firebase.
# Each file is copied only where it belongs (both are gitignored); nothing here prints their contents.
firebase_dir="${MA_FIREBASE_DIR:-$HOME/.config/master-agent/firebase}"
IOS_FIREBASE="$ROOT/ios/App/GoogleService-Info.plist"
ANDROID_FIREBASE="$ROOT/android/app/google-services.json"
if [ -f "$firebase_dir/GoogleService-Info.plist" ]; then
  mkdir -p "$ROOT/ios/App"
  cmp -s "$firebase_dir/GoogleService-Info.plist" "$IOS_FIREBASE" || cp "$firebase_dir/GoogleService-Info.plist" "$IOS_FIREBASE"
fi
if [ -f "$firebase_dir/google-services.json" ]; then
  mkdir -p "$ROOT/android/app"
  cmp -s "$firebase_dir/google-services.json" "$ANDROID_FIREBASE" || cp "$firebase_dir/google-services.json" "$ANDROID_FIREBASE"
fi
ios=no; android=no
[ ! -f "$IOS_FIREBASE" ] || ios=yes
[ ! -f "$ANDROID_FIREBASE" ] || android=yes
if [ "$ios" = yes ] || [ "$android" = yes ]; then
  echo "analytics: Firebase config (iPhone: $ios, Android: $android)"
else
  echo "analytics: none. No Firebase config: the app sends no analytics"
fi
