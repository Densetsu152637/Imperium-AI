#!/usr/bin/perl
use strict;
use warnings;
use Cwd qw(abs_path);
use Errno qw(ENOENT);
use Fcntl qw(O_NOFOLLOW O_NONBLOCK O_RDONLY O_WRONLY O_TRUNC O_CREAT O_EXCL S_ISREG);
use File::Basename qw(dirname);
use File::Temp qw(tempdir);

use constant BEGIN_MARKER => '# >>> Imperium CLI >>>';
use constant END_MARKER => '# <<< Imperium CLI <<<';
use constant CREATE_MARKER => "# Created by Install CLI\n";
use constant MAX_PROFILE_BYTES => 1024 * 1024;

sub absolute_path {
    my ($path) = @_;
    die "Use an absolute path without control characters.\n"
        unless defined($path) && $path =~ m{\A/} && $path !~ /[[:cntrl:]]/;
    return $path;
}

sub profile_path {
    my ($path) = @_;
    absolute_path($path);
    my ($name) = $path =~ m{/(\.zlogin|\.bash_profile|\.bash_login|\.profile)\z};
    die "Select a zsh or Bash login profile (.zlogin, .bash_profile, .bash_login or .profile).\n"
        unless defined $name;
    my $dir = absolute_path(abs_path(dirname($path)));
    my @info = stat($dir);
    die "Use an existing profile directory owned and writable by your account: $dir\n"
        unless -d _ && -w _ && $info[4] == $< && !($info[2] & 0022);
    return "$dir/$name";
}

sub snapshot_key {
    my (@info) = @_;
    # Exclude the access time, which reading the profile may change.
    return join ':', @info[0 .. 7, 9, 10];
}

sub read_profile {
    my ($profile) = @_;
    my @path_info = lstat($profile);
    if (!@path_info) {
        return if $! == ENOENT;
        die "Cannot inspect $profile: $!\n";
    }
    die "Refusing to edit $profile. Use a regular, unlinked file owned and writable by your account.\n"
        unless S_ISREG($path_info[2]) && $path_info[3] == 1
            && $path_info[4] == $< && ($path_info[2] & 0200) && !($path_info[2] & 0022);
    sysopen(my $source, $profile, O_RDONLY | O_NOFOLLOW | O_NONBLOCK)
        or die "Cannot open $profile: $!\n";
    binmode($source, ':raw') or die "Cannot read $profile as bytes: $!\n";
    my $size = read($source, my $bytes, MAX_PROFILE_BYTES + 1);
    die "Cannot read $profile: $!\n" unless defined $size;
    my @file_info = stat($source);
    close($source) or die "Cannot close $profile: $!\n";
    die "$profile changed while being read. Retry when it is no longer being edited.\n"
        unless @file_info && snapshot_key(@path_info) eq snapshot_key(@file_info);
    die "$profile is too large or is not a text profile.\n"
        if $size > MAX_PROFILE_BYTES || index($bytes, "\0") >= 0;
    return { bytes => $bytes, info => \@file_info };
}

sub expect_current_profile {
    my ($profile, $before) = @_;
    my $current = read_profile($profile);
    return if !defined($before) && !defined($current);
    return if defined($before) && defined($current)
        && $before->{bytes} eq $current->{bytes}
        && snapshot_key(@{$before->{info}}) eq snapshot_key(@{$current->{info}});
    die "$profile changed after it was inspected. Retry with the current file.\n";
}

sub save_profile {
    my ($profile, $before, $bytes) = @_;
    expect_current_profile($profile, $before);
    if (!defined $bytes) {
        unlink($profile) or die "Cannot remove $profile: $!\n";
        return;
    }

    # Stage the edit in the same directory so replacement is atomic and cp can retain the
    # original mode, ownership, extended attributes, ACLs and flags.
    my $stage = tempdir('.imperium-cli-XXXXXXXX', DIR => dirname($profile), CLEANUP => 1);
    my $next = "$stage/profile";
    my $flags = O_WRONLY | O_NOFOLLOW;
    if (defined $before) {
        system('/bin/cp', '-pP', $profile, $next) == 0
            or die "Cannot stage $profile while preserving its metadata.\n";
        my @info = lstat($next);
        my @original = @{$before->{info}};
        die "Cannot preserve the mode or ownership of $profile.\n"
            unless @info && join(':', @info[2, 4, 5]) eq join(':', @original[2, 4, 5]);
        $flags |= O_TRUNC;
    } else {
        $flags |= O_CREAT | O_EXCL;
    }
    sysopen(my $output, $next, $flags, 0600) or die "Cannot open staged profile: $!\n";
    binmode($output, ':raw') or die "Cannot write staged profile as bytes: $!\n";
    print {$output} $bytes or die "Cannot write staged profile: $!\n";
    close($output) or die "Cannot close staged profile: $!\n";

    expect_current_profile($profile, $before);
    if (defined $before) {
        rename($next, $profile) or die "Cannot replace $profile: $!\n";
    } else {
        # link fails if an editor has created the profile since the last check.
        link($next, $profile) or die "Cannot create $profile without replacing a file: $!\n";
    }
}

sub shell_quote {
    my ($value) = @_;
    $value =~ s/'/'\\''/g;
    return "'$value'";
}

sub profile_block {
    my ($bin_dir) = @_;
    my $quoted_bin_dir = shell_quote($bin_dir);
    my $launcher = shell_quote("$bin_dir/imperium");
    # The leading blank line separates the block even if the old file ended without a newline.
    return "\n\n" . BEGIN_MARKER . "\n" . <<"SHELL" . END_MARKER . "\n";
if [ -x $launcher ]; then
    case ":\${PATH-}:" in
        *:$quoted_bin_dir:*) ;;
        *) export PATH="\${PATH:+\$PATH:}"$quoted_bin_dir ;;
    esac
fi
SHELL
}

sub owned_block {
    my ($profile, $bytes, $block) = @_;
    my $begin = BEGIN_MARKER;
    my $end = END_MARKER;
    my $start_count = () = $bytes =~ /^\Q$begin\E/mg;
    my $end_count = () = $bytes =~ /^\Q$end\E/mg;
    return if !$start_count && !$end_count;
    my $created_block = $block;
    $created_block =~ s/^(\n\n[^\n]*\n)/$1 . CREATE_MARKER/e;
    for my $candidate ($created_block, $block) {
        return $candidate if $start_count == 1 && $end_count == 1 && index($bytes, $candidate) >= 0;
    }
    die "The Imperium CLI entry in $profile was edited or belongs to another app location. "
        . "Review the marked lines before changing the profile.\n";
}

sub report_earlier_command {
    my ($bin_dir) = @_;
    for my $dir (split /:/, $ENV{PATH} // '', -1) {
        return if $dir eq $bin_dir;
        my $command = ($dir eq '' ? '.' : $dir) . '/imperium';
        if (-f $command && -x _) {
            print "The current PATH already finds $command first. Its priority is preserved.\n";
            return;
        }
    }
}

sub main {
    my ($action, $requested_profile) = @ARGV;
    die "Usage: /usr/bin/perl cli-path.pl install|remove /absolute/path/to/login-profile\n"
        unless @ARGV == 2 && ($action eq 'install' || $action eq 'remove');
    die "Run Install CLI or Remove CLI as your regular account, without sudo.\n"
        if $< == 0 || $> != $<;
    my $profile = profile_path($requested_profile);
    my $helper_dir = dirname(absolute_path(abs_path($0)));
    my $bin_dir = "$helper_dir/bin";
    die "The app path contains a colon, which cannot be escaped in PATH.\n" if $bin_dir =~ /:/;
    if ($action eq 'install') {
        die "Copy Imperium.app from the disk image to its installed location first.\n"
            if $helper_dir =~ m{\A/Volumes/};
        my $sidecars = dirname(dirname($helper_dir)) . '/MacOS';
        die "The installed Imperium app is missing its CLI launcher, CLI or daemon.\n"
            unless -x "$bin_dir/imperium" && -x "$sidecars/imperium" && -x "$sidecars/imperium-core";
    }

    my $before = read_profile($profile);
    my $bytes = defined($before) ? $before->{bytes} : '';
    my $block = profile_block($bin_dir);
    my $owned = owned_block($profile, $bytes, $block);
    if ($action eq 'install' && defined $owned) {
        print "Imperium CLI is already enabled in $profile.\n";
        report_earlier_command($bin_dir);
        return;
    }
    if ($action eq 'remove' && !defined $owned) {
        print "No Imperium CLI entry in $profile.\n";
        return;
    }

    my $label = $action eq 'install' ? 'Install CLI' : 'Remove CLI';
    local $| = 1;
    print "$label for $bin_dir/imperium\nUpdate $profile? [y/N] ";
    my $answer = <STDIN>;
    if (!defined($answer) || $answer !~ /\A(?:y|yes)\s*\z/i) {
        print "Cancelled.\n";
        return;
    }

    if ($action eq 'install') {
        $block =~ s/^(\n\n[^\n]*\n)/$1 . CREATE_MARKER/e unless defined $before;
        save_profile($profile, $before, $bytes . $block);
        print "Imperium CLI enabled. Open a new login shell and run imperium --version.\n";
        report_earlier_command($bin_dir);
    } else {
        my $offset = index($bytes, $owned);
        my $prefix = substr($bytes, 0, $offset);
        my $suffix = substr($bytes, $offset + length($owned));
        # Preserve separation when a later edit followed a profile without a final newline.
        if (length($suffix) && $prefix =~ /[^\n]\z/) {
            $prefix .= $prefix =~ /\\\z/ ? "\n\n" : "\n";
        }
        my $remaining = $prefix . $suffix;
        my $created = index($owned, CREATE_MARKER) >= 0;
        save_profile($profile, $before, $created && $remaining eq '' ? undef : $remaining);
        print "Imperium CLI entry removed. Open a new login shell to refresh PATH.\n";
    }
}

main();
